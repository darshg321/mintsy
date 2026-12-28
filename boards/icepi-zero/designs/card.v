// Asks the card in the microSD socket who it is, over SPI with 400 kHz, and tells the computer what it said, at 115200 baud: the answer to
// CMD0, "go idle", is 01, and that to CMD8, "voltage range", is 01 00 00 01 AA (SD Physical Layer Specification, 7.3). Then "done".
module top (input clk, output usb_tx, output sd_clk, output sd_mosi, input sd_miso, output sd_csn, output [4:0] led);
    reg [5:0] divider = 0;
    reg sck = 0;
    wire tick = divider == 62;
    always @(posedge clk) begin
        divider <= tick ? 6'd0 : divider + 6'd1;
        if (tick) sck <= ~sck;
    end
    wire falls = tick & sck, rises = tick & ~sck;

    reg [9:0] count = 0;     // bits sent since power-on
    reg [47:0] command = {48{1'b1}};
    reg select = 1;
    reg [2:0] state = 0;
    reg [39:0] answer = 0;
    reg [5:0] bits = 0;      // of the answer that are in
    reg started = 0;
    reg [7:0] text [0:31];
    reg [5:0] length = 0;
    assign sd_clk = sck, sd_mosi = command[47], sd_csn = select;

    function [7:0] hex(input [3:0] value);
        hex = value < 10 ? 8'd48 + value : 8'd55 + value;
    endfunction
    integer i;
    always @(posedge clk) begin
        if (falls) begin
            command <= {command[46:0], 1'b1};
            count <= count + 10'd1;
            case (state)
                0: if (count == 100) begin        // "at least 74 clocks" with the card not selected
                    select <= 0; command <= 48'h400000000095; state <= 1; started <= 0; bits <= 0; count <= 0;
                end
                1: if (bits == 8) begin
                    text[0] <= hex(answer[7:4]); text[1] <= hex(answer[3:0]); text[2] <= 8'd32; length <= 3;
                    select <= 1; state <= 2; count <= 0;
                end
                2: if (count == 16) begin
                    select <= 0; command <= 48'h48000001AA87; state <= 3; started <= 0; bits <= 0; count <= 0;
                end
                3: if (bits == 40) begin
                    for (i = 0; i < 10; i = i + 1) text[3 + i] <= hex(answer[(9 - i) * 4 +: 4]);
                    text[13] <= 8'd32; text[14] <= "d"; text[15] <= "o"; text[16] <= "n"; text[17] <= "e"; text[18] <= 8'd10;
                    length <= 19; select <= 1; state <= 4;
                end
                default: ;
            endcase
        end
        // the answer begins with the first 0 after the command
        if (rises && (state == 1 || state == 3) && count > 48 && !(bits == (state == 1 ? 8 : 40))) begin
            if (started || !sd_miso) begin
                started <= 1; answer <= {answer[38:0], sd_miso}; bits <= bits + 6'd1;
            end
        end
    end

    // 50 MHz / 434 = 115207 baud
    reg [8:0] baud = 0;
    reg [9:0] shift = 10'h3FF;
    reg [3:0] left = 0;
    reg [5:0] sent = 0;
    reg [24:0] pause = 0;
    assign usb_tx = shift[0];
    assign led = {state == 4, started, state[2:0]};
    always @(posedge clk) begin
        // the computer needs a moment to see the port
        if (!pause[24]) pause <= pause + 25'd1;
        baud <= baud == 433 ? 9'd0 : baud + 9'd1;
        if (baud == 433) begin
            if (left != 0) begin
                shift <= {1'b1, shift[9:1]}; left <= left - 4'd1;
            end else if (pause[24] && sent != length) begin
                shift <= {1'b1, text[sent], 1'b0}; left <= 10; sent <= sent + 6'd1;
            end
        end
    end
endmodule
