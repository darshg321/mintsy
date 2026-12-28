// Flip-flops of every kind, carries, wide multiplexers, a clock that the design makes itself.
module top(input [15:0] in, output [47:0] out);
    wire clk = in[0], clk2 = in[1], rst = in[2], ce = in[3];
    wire [11:0] a = in[15:4];
    reg [15:0] count = 0, down = 16'hBEEF;
    reg [11:0] asy = 12'h5A5, neg = 0, sum = 0, hold = 12'hFFF;
    always @(posedge clk) if (ce) count <= count + {4'b0, a}; else count <= count + 1;
    always @(posedge clk) if (rst) down <= 16'hBEEF; else if (!ce) down <= down - {a, 4'h3};
    always @(posedge clk2 or posedge rst) if (rst) asy <= 12'h5A5; else if (ce) asy <= asy ^ a;
    always @(negedge clk) if (!rst) neg <= a + neg; else neg <= 12'h801;
    always @(posedge clk2) begin sum <= (a > sum) ? a - sum : sum - a; if (ce & rst) hold <= ~a; end
    reg [7:0] slow = 0;
    always @(posedge count[2]) slow <= slow + 1;
    // 64 to 1
    wire [63:0] many = {count, down, asy, neg, 8'h5C};
    wire one = many[a[5:0]];
    wire [3:0] lut = {^count, &down[3:0], |asy, a[3:0] == neg[3:0]};
    assign out = {one, lut[2:0], slow, sum, neg ^ hold, asy};
endmodule
